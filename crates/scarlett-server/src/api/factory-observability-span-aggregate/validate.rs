use super::super::factory_scarlett_api_observability_span_query::planner::{
    Issue as PredicateIssue, Planned, Planner, plan_predicate, shape_failures,
};
use serde_json::{Value, json};
use std::collections::HashSet;

const GENERIC: &str = "The value does not match the span-aggregate request contract";
const COMPLEXITY: &str = "Predicates are limited to 100 nodes and 12 levels";
const MEASURES_DISTINCT: &str = "Measures must be distinct";
const DIMS_DISTINCT: &str = "Dimensions must be distinct";
const MEASURE_FIELDS: [&str; 38] = [
    "count",
    "duration.avg",
    "duration.min",
    "duration.max",
    "duration.p50",
    "duration.p90",
    "duration.p95",
    "duration.p99",
    "errorCount",
    "errorRate",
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
    "timeToFirstToken.avg",
    "timeToFirstToken.min",
    "timeToFirstToken.max",
    "timeToFirstToken.p50",
    "timeToFirstToken.p90",
    "timeToFirstToken.p95",
    "timeToFirstToken.p99",
    "timeToFirstToken.count",
    "timeToFirstChunk.avg",
    "timeToFirstChunk.min",
    "timeToFirstChunk.max",
    "timeToFirstChunk.p50",
    "timeToFirstChunk.p90",
    "timeToFirstChunk.p95",
    "timeToFirstChunk.p99",
    "timeToFirstChunk.count",
];
const BUCKETS: [(&str, i64); 5] = [
    ("1m", 60),
    ("5m", 300),
    ("15m", 900),
    ("1h", 3600),
    ("1d", 86400),
];
const SPAN_DIMENSIONS: [&str; 23] = [
    "name",
    "spanType",
    "entityType",
    "entityId",
    "entityName",
    "parentEntityType",
    "parentEntityName",
    "rootEntityType",
    "rootEntityName",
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
    "model",
    "provider",
];
const MAX_RANGE: chrono::TimeDelta = chrono::TimeDelta::days(365);

pub(super) struct Plan {
    pub from: chrono::DateTime<chrono::Utc>,
    pub to: chrono::DateTime<chrono::Utc>,
    pub interval_seconds: Option<i64>,
    pub limit: i64,
    pub dimension_names: Vec<String>,
    pub measures: Vec<String>,
    pub having: Option<Value>,
    pub order_field: String,
    pub order_desc: bool,
    pub where_tree: Option<Planned>,
}

fn issue(code: &str, path: Vec<Value>, message: &str) -> Value {
    json!({"code":code,"path":path,"message":message})
}

fn generic(path: Vec<Value>) -> Value {
    issue("invalid_request", path, GENERIC)
}

fn normalized_path(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("${")
        .and_then(|value| value.strip_suffix('}'))
        .unwrap_or(trimmed)
        .trim()
        .to_owned()
}

fn normalized_measure(raw: &str) -> String {
    match raw.strip_prefix("countDistinct.") {
        Some(field) => format!("countDistinct.{}", normalized_path(field)),
        None => normalized_path(raw),
    }
}

fn contains_relation(root: &Value) -> bool {
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        let Some(object) = node.as_object() else {
            continue;
        };
        if ["spans", "scores", "feedback"]
            .iter()
            .any(|field| object.contains_key(*field))
        {
            return true;
        }
        match object.get("op").and_then(Value::as_str) {
            Some("and" | "or") => {
                if let Some(args) = object.get("args").and_then(Value::as_array) {
                    pending.extend(args.iter());
                }
            }
            Some("not") => {
                if let Some(arg) = object.get("arg") {
                    pending.push(arg);
                }
            }
            _ => {}
        }
    }
    false
}

fn allowed_dimension(path: &str) -> Option<()> {
    let _: () = match path {
        "status" | "executionSource" | "name" | "spanType" | "entityType" | "entityId"
        | "entityName" | "parentEntityType" | "parentEntityName" | "rootEntityType"
        | "rootEntityName" | "environment" | "outcome" | "stopReason" | "serviceName"
        | "threadId" | "resourceId" | "userId" | "sessionId" | "organizationId"
        | "experimentId" | "model" | "provider" => (),
        _ => return None,
    };
    Some(())
}

fn issue_from_predicate(issue: PredicateIssue) -> Value {
    json!({"code":issue.code,"path":issue.path,"message":issue.message})
}

pub(super) fn check_complexity(tree: &Value, root: &str) -> Option<Vec<Value>> {
    let mut stack = vec![(tree, vec![Value::String(root.to_owned())], 1usize)];
    let mut nodes = 0usize;
    while let Some((node, path, depth)) = stack.pop() {
        nodes = nodes.saturating_add(1);
        if depth > 12 || nodes > 100 {
            return Some(path);
        }
        let Some(object) = node.as_object() else {
            continue;
        };
        match object.get("op").and_then(Value::as_str) {
            Some("and" | "or") => {
                if let Some(args) = object.get("args").and_then(Value::as_array) {
                    if args.len() > 100usize.saturating_sub(nodes + stack.len()) {
                        return Some(path);
                    }
                    for (index, child) in args.iter().enumerate().rev() {
                        let mut child_path = path.clone();
                        child_path.extend([Value::String("args".into()), json!(index)]);
                        stack.push((child, child_path, depth + 1));
                    }
                }
            }
            Some("not") => {
                if let Some(child) = object.get("arg") {
                    let mut child_path = path;
                    child_path.push(Value::String("arg".into()));
                    stack.push((child, child_path, depth + 1));
                }
            }
            _ => {}
        }
    }
    None
}

fn validate_having_shape(node: &Value, path: &[Value], issues: &mut Vec<Value>) {
    let Some(object) = node.as_object() else {
        issues.push(generic(path.to_vec()));
        return;
    };
    let Some(op) = object.get("op").and_then(Value::as_str) else {
        issues.push(generic(path.to_vec()));
        return;
    };
    match op {
        "and" | "or" if object.len() == 2 => {
            if let Some(args) = object
                .get("args")
                .and_then(Value::as_array)
                .filter(|args| !args.is_empty())
            {
                for (index, child) in args.iter().enumerate() {
                    let mut child_path = path.to_vec();
                    child_path.extend([Value::String("args".into()), json!(index)]);
                    validate_having_shape(child, &child_path, issues);
                }
            } else {
                issues.push(generic(path.to_vec()));
            }
        }
        "not" if object.len() == 2 => match object.get("arg") {
            Some(child) => {
                let mut child_path = path.to_vec();
                child_path.push(Value::String("arg".into()));
                validate_having_shape(child, &child_path, issues);
            }
            None => issues.push(generic(path.to_vec())),
        },
        "eq" | "ne" | "lt" | "lte" | "gt" | "gte" if object.len() == 3 => {
            let valid_left = object
                .get("left")
                .and_then(Value::as_object)
                .is_some_and(|value| {
                    value.len() == 1
                        && value
                            .get("path")
                            .and_then(Value::as_str)
                            .is_some_and(|text| !text.is_empty() && text.len() <= 128)
                });
            let valid_right = object
                .get("right")
                .and_then(Value::as_object)
                .is_some_and(|value| value.len() == 1 && value.contains_key("literal"));
            if !valid_left || !valid_right {
                issues.push(generic(path.to_vec()));
            }
        }
        "in" | "notIn" if object.len() == 3 => {
            let valid_value = object
                .get("value")
                .and_then(Value::as_object)
                .is_some_and(|value| {
                    value.len() == 1
                        && value
                            .get("path")
                            .and_then(Value::as_str)
                            .is_some_and(|text| !text.is_empty() && text.len() <= 128)
                });
            let valid_set = object
                .get("set")
                .and_then(Value::as_array)
                .is_some_and(|set| {
                    !set.is_empty()
                        && set.len() <= 100
                        && set.iter().all(|item| {
                            item.as_object().is_some_and(|value| {
                                value.len() == 1 && value.contains_key("literal")
                            })
                        })
                });
            if !valid_value || !valid_set {
                issues.push(generic(path.to_vec()));
            }
        }
        "exists" | "notExists" if object.len() == 2 => {
            if !object
                .get("path")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty() && text.len() <= 512)
            {
                issues.push(generic(path.to_vec()));
            }
        }
        "includes" | "notIncludes" if object.len() == 3 => {
            if !object
                .get("path")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty() && text.len() <= 512)
                || !object
                    .get("value")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty() && text.len() <= 512)
            {
                issues.push(generic(path.to_vec()));
            }
        }
        "matches" | "notMatches" if object.len() == 3 => {
            let left = object
                .get("left")
                .and_then(Value::as_object)
                .is_some_and(|value| {
                    value.len() == 1
                        && value
                            .get("path")
                            .and_then(Value::as_str)
                            .is_some_and(|text| !text.is_empty() && text.len() <= 512)
                });
            let right = object
                .get("right")
                .and_then(Value::as_object)
                .is_some_and(|value| {
                    value.len() == 1 && value.get("literal").and_then(Value::as_str).is_some()
                });
            if !left || !right {
                issues.push(generic(path.to_vec()));
            }
        }
        "hasAllTokens" if object.len() == 3 => {
            let left = object
                .get("left")
                .and_then(Value::as_object)
                .is_some_and(|value| {
                    value.len() == 1
                        && value
                            .get("path")
                            .and_then(Value::as_str)
                            .is_some_and(|text| !text.is_empty() && text.len() <= 512)
                });
            let right = object
                .get("right")
                .and_then(Value::as_object)
                .is_some_and(|value| {
                    value.len() == 1 && value.get("literal").and_then(Value::as_str).is_some()
                });
            if !left || !right {
                issues.push(generic(path.to_vec()));
            }
        }
        _ => issues.push(generic(path.to_vec())),
    }
}

fn having_issues(node: &Value, measures: &[String], path: &[Value], issues: &mut Vec<Value>) {
    let op = node.get("op").and_then(Value::as_str).unwrap_or_default();
    if matches!(op, "and" | "or") {
        if let Some(args) = node.get("args").and_then(Value::as_array) {
            for (index, child) in args.iter().enumerate() {
                let mut child_path = path.to_vec();
                child_path.extend([Value::String("args".into()), json!(index)]);
                having_issues(child, measures, &child_path, issues);
            }
        }
        return;
    }
    if op == "not" {
        let mut child_path = path.to_vec();
        child_path.push(Value::String("arg".into()));
        if let Some(child) = node.get("arg") {
            having_issues(child, measures, &child_path, issues);
        }
        return;
    }
    let field = if matches!(op, "in" | "notIn") {
        node.pointer("/value/path").and_then(Value::as_str)
    } else {
        node.pointer("/left/path").and_then(Value::as_str)
    };
    let named = field
        .map(normalized_measure)
        .is_some_and(|name| name == "count" || measures.contains(&name));
    if !named {
        let mut issue_path = path.to_vec();
        if matches!(op, "in" | "notIn") {
            issue_path.push(Value::String("value".into()));
        } else {
            issue_path.push(Value::String("left".into()));
        }
        issue_path.push(Value::String("path".into()));
        issues.push(issue(
            "field_not_allowed",
            issue_path,
            "having may only reference requested measures or count",
        ));
        return;
    }
    let values: Vec<(&str, &Value)> = if matches!(op, "in" | "notIn") {
        node.get("set")
            .and_then(Value::as_array)
            .map(|set| set.iter().map(|value| ("set", value)).collect())
            .unwrap_or_default()
    } else {
        node.pointer("/right/literal")
            .map(|value| vec![("right", value)])
            .unwrap_or_default()
    };
    for (key, value) in values {
        if !value
            .get("literal")
            .and_then(Value::as_f64)
            .is_some_and(f64::is_finite)
        {
            let mut issue_path = path.to_vec();
            issue_path.push(Value::String(key.into()));
            if key == "right" {
                issue_path.push(Value::String("literal".into()));
            } else {
                issue_path.push(json!(0));
            }
            issues.push(issue(
                "invalid_literal",
                issue_path,
                "Comparison literals in having must be finite numbers",
            ));
            return;
        }
    }
}

pub(super) fn validate(parsed: Option<Value>) -> Result<Plan, (String, Vec<Value>)> {
    let Some(Value::Object(root)) = parsed else {
        return Err((
            "The span aggregate query is invalid".into(),
            vec![generic(Vec::new())],
        ));
    };
    if root
        .values()
        .any(|value| !scarlett_core::contracts::js_json::within_json_limits(value, 64, 100_000))
    {
        return Err((
            "The span aggregate query is invalid".into(),
            vec![issue("predicate_too_complex", Vec::new(), COMPLEXITY)],
        ));
    }
    let allowed = [
        "timeRange",
        "where",
        "groupBy",
        "interval",
        "measures",
        "having",
        "orderBy",
        "limit",
    ];
    let mut schema = Vec::new();
    if root.keys().any(|key| !allowed.contains(&key.as_str())) {
        schema.push(generic(Vec::new()));
    }
    let time_range = root.get("timeRange").and_then(Value::as_object);
    let (from, to) = match time_range {
        Some(range)
            if range.len() == 2 && range.contains_key("from") && range.contains_key("to") =>
        {
            let from = range.get("from").and_then(Value::as_str).and_then(super::super::factory_scarlett_api_observability_span_query::planner::parse_offset_datetime);
            let to = range.get("to").and_then(Value::as_str).and_then(super::super::factory_scarlett_api_observability_span_query::planner::parse_offset_datetime);
            match (from, to) {
                (Some(from), Some(to))
                    if from < to && to.signed_duration_since(from) <= MAX_RANGE =>
                {
                    (Some(from), Some(to))
                }
                _ => {
                    schema.push(generic(vec![json!("timeRange")]));
                    (None, None)
                }
            }
        }
        _ => {
            schema.push(generic(vec![json!("timeRange")]));
            (None, None)
        }
    };
    for field in ["where", "having"] {
        if let Some(tree) = root.get(field)
            && let Some(path) = check_complexity(tree, field)
        {
            schema.push(issue("predicate_too_complex", path, COMPLEXITY));
            return Err(("The span aggregate query is invalid".into(), schema));
        }
    }
    let where_tree = match root.get("where") {
        None => None,
        Some(Value::Null) => {
            schema.push(generic(vec![json!("where")]));
            None
        }
        Some(tree) => {
            if contains_relation(tree) {
                schema.push(generic(vec![json!("where")]));
                None
            } else {
                let mut path = vec!["where".to_owned()];
                let mut shape = Vec::new();
                if shape_failures(tree, &mut path, &mut shape) {
                    schema.extend(shape.into_iter().map(issue_from_predicate));
                    None
                } else {
                    let mut planner = Planner::new();
                    let planned = plan_predicate(tree, &["where".to_owned()], 1, &mut planner);
                    schema.extend(planner.issues.into_iter().map(issue_from_predicate));
                    planned
                }
            }
        }
    };
    let mut dimension_names = Vec::new();
    match root.get("groupBy") {
        None => {}
        Some(Value::Array(items)) if items.len() <= 2 => {
            let mut seen = HashSet::new();
            for (index, item) in items.iter().enumerate() {
                let Some(raw) = item
                    .as_str()
                    .filter(|raw| !raw.is_empty() && raw.len() <= 128)
                else {
                    schema.push(generic(vec![json!("groupBy"), json!(index)]));
                    continue;
                };
                let name = normalized_path(raw);
                if !seen.insert(name.clone()) {
                    schema.push(issue(
                        "invalid_request",
                        vec![json!("groupBy"), json!(index)],
                        DIMS_DISTINCT,
                    ));
                    continue;
                }
                dimension_names.push(name.clone());
                match allowed_dimension(&name) {
                    Some(()) => {}
                    None => schema.push(issue(
                        "field_not_allowed",
                        vec![json!("groupBy"), json!(index)],
                        "The field cannot be used as a dimension",
                    )),
                }
            }
        }
        Some(Value::Array(_)) => schema.push(generic(vec![json!("groupBy")])),
        Some(_) => schema.push(generic(vec![json!("groupBy")])),
    }
    let measures = match root.get("measures") {
        Some(Value::Array(items)) if !items.is_empty() => {
            let mut result = Vec::with_capacity(items.len());
            let mut seen = HashSet::new();
            for (index, item) in items.iter().enumerate() {
                let Some(raw) = item.as_str().filter(|text| text.len() <= 128) else {
                    schema.push(generic(vec![json!("measures"), json!(index)]));
                    continue;
                };
                let name = normalized_measure(raw);
                let valid = MEASURE_FIELDS.contains(&name.as_str())
                    || name
                        .strip_prefix("countDistinct.")
                        .is_some_and(|field| !field.is_empty() && field.len() <= 128);
                if !valid {
                    schema.push(generic(vec![json!("measures"), json!(index)]));
                } else if !seen.insert(name.clone()) {
                    schema.push(issue(
                        "invalid_request",
                        vec![json!("measures"), json!(index)],
                        MEASURES_DISTINCT,
                    ));
                } else {
                    result.push(name);
                }
            }
            result
        }
        _ => {
            schema.push(generic(vec![json!("measures")]));
            Vec::new()
        }
    };
    let interval_seconds = match root.get("interval") {
        None => None,
        Some(Value::String(interval)) => match BUCKETS.iter().find(|(name, _)| *name == interval) {
            Some((_, width)) => Some(*width),
            None => {
                schema.push(generic(vec![json!("interval")]));
                None
            }
        },
        Some(_) => {
            schema.push(generic(vec![json!("interval")]));
            None
        }
    };
    let limit = match root.get("limit") {
        None => 100,
        Some(Value::Number(number)) => match number.as_f64().filter(|value| {
            value.is_finite() && value.fract() == 0.0 && (1.0..=1000.0).contains(value)
        }) {
            Some(value) => value as i64,
            None => {
                schema.push(generic(vec![json!("limit")]));
                100
            }
        },
        Some(_) => {
            schema.push(generic(vec![json!("limit")]));
            100
        }
    };
    let (order_field, order_desc) = match root.get("orderBy") {
        None => ("count".to_owned(), true),
        Some(Value::Object(order))
            if order.len() == 2 && order.keys().all(|key| key == "field" || key == "direction") =>
        {
            let field = order
                .get("field")
                .and_then(Value::as_str)
                .filter(|field| !field.is_empty())
                .map(normalized_measure);
            let direction = order.get("direction").and_then(Value::as_str);
            match (field, direction) {
                (Some(field), Some("asc")) => (field, false),
                (Some(field), Some("desc")) => (field, true),
                _ => {
                    schema.push(generic(vec![json!("orderBy")]));
                    ("count".into(), true)
                }
            }
        }
        Some(_) => {
            schema.push(generic(vec![json!("orderBy")]));
            ("count".into(), true)
        }
    };
    let having = match root.get("having") {
        None => None,
        Some(tree) => {
            let mut issues = Vec::new();
            validate_having_shape(tree, &[json!("having")], &mut issues);
            if issues.is_empty() {
                Some(tree.clone())
            } else {
                schema.extend(issues);
                None
            }
        }
    };
    if !schema.is_empty() {
        return Err(("The span aggregate query is invalid".into(), schema));
    }
    let (Some(from), Some(to)) = (from, to) else {
        return Err((
            "The span aggregate query is invalid".into(),
            vec![generic(vec![json!("timeRange")])],
        ));
    };
    let from_ms = from.timestamp_millis();
    let to_ms = to.timestamp_millis();
    let mut planning = Vec::new();
    if let Some(interval) = interval_seconds {
        let width_ms = interval.saturating_mul(1000);
        let buckets = (to_ms - 1).div_euclid(width_ms) - from_ms.div_euclid(width_ms) + 1;
        if buckets > 1000 {
            let smallest = BUCKETS
                .iter()
                .find(|(_, seconds)| {
                    (to_ms - 1).div_euclid(seconds * 1000) - from_ms.div_euclid(seconds * 1000)
                        < 1000
                })
                .map(|(name, _)| *name)
                .unwrap_or("1d");
            planning.push(issue("too_many_buckets", vec![json!("interval")], &format!("The interval produces more than 1000 buckets; the smallest permitted interval is {smallest}")));
        } else if limit.saturating_mul(buckets) > 10_000 {
            planning.push(issue(
                "too_many_rows",
                vec![json!("limit")],
                "limit × buckets cannot exceed 10000 rows; lower limit or widen interval",
            ));
        }
    }
    for (index, dimension) in dimension_names.iter().enumerate() {
        if !SPAN_DIMENSIONS.contains(&dimension.as_str()) {
            planning.push(issue(
                "field_not_allowed",
                vec![json!("groupBy"), json!(index)],
                "The field cannot be used as a dimension",
            ));
        }
    }
    for (index, measure) in measures.iter().enumerate() {
        if let Some(field) = measure.strip_prefix("countDistinct.")
            && field != "traceId"
            && !SPAN_DIMENSIONS.contains(&field)
        {
            planning.push(issue(
                "field_not_allowed",
                vec![json!("measures"), json!(index)],
                "The measure is not supported",
            ));
        }
    }
    if let Some(tree) = &having {
        having_issues(tree, &measures, &[json!("having")], &mut planning);
    }
    if order_field != "count"
        && !measures.contains(&order_field)
        && !dimension_names.contains(&order_field)
    {
        planning.push(issue(
            "field_not_allowed",
            vec![json!("orderBy"), json!("field")],
            "orderBy must reference a requested measure, count, or a requested dimension",
        ));
    }
    if !planning.is_empty() {
        return Err(("The trace query is invalid".into(), planning));
    }
    Ok(Plan {
        from,
        to,
        interval_seconds,
        limit,
        dimension_names,
        measures,
        having,
        order_field,
        order_desc,
        where_tree,
    })
}

#[cfg(test)]
mod tests {
    use super::validate;
    use serde_json::json;

    #[test]
    fn validates_span_specific_dimensions_and_predicates() {
        let valid = validate(Some(json!({
            "timeRange":{"from":"2026-02-10T00:00:00Z","to":"2026-02-10T00:03:00Z"},
            "where":{"op":"gte","left":{"path":"durationMs"},"right":{"literal":1}},
            "groupBy":["name","status"],"interval":"1m","measures":["count","duration.p95"],
            "orderBy":{"field":"duration.p95","direction":"desc"},"limit":10
        })));
        assert!(valid.is_ok());
    }

    #[test]
    fn rejects_scope_identity_as_dimension_and_rejects_budget_overflow() {
        let invalid = validate(Some(json!({
            "timeRange":{"from":"2026-02-10T00:00:00Z","to":"2026-02-10T00:03:00Z"},
            "groupBy":["spanId"],"measures":["count"]
        })));
        assert!(invalid.is_err());
        let over_budget = validate(Some(json!({
            "timeRange":{"from":"2026-02-10T00:00:00Z","to":"2026-02-11T00:00:00Z"},
            "interval":"1m","measures":["count"]
        })));
        assert!(over_budget.is_err());
    }
}
