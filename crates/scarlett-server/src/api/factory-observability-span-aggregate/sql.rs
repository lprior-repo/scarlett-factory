use super::super::factory_scarlett_api_observability_span_query::sql::{Param, compile_predicate};
use super::validate::Plan;
use serde_json::{Value, json};
use std::fmt::Write as _;

pub(super) const BYTE_CAP: usize = 8 * 1024 * 1024;
const MAX_MEASURES: usize = 128;
const MAX_PARAMETERS: usize = 12_000;
const MAX_STATEMENT_BYTES: usize = 1024 * 1024;

#[derive(Debug)]
pub(super) enum Failure {
    Resource,
    Timeout,
    Other(String),
}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        if let Some(database) = error.as_database_error() {
            match database.code().as_deref() {
                Some("53200" | "53400") => return Self::Resource,
                Some("57014") if database.message().contains("statement timeout") => {
                    return Self::Timeout;
                }
                _ => {}
            }
        }
        Self::Other(error.to_string())
    }
}

fn invalid_plan() -> Failure {
    Failure::Other("Invalid compiled span aggregate plan".into())
}

fn add_param(params: &mut Vec<Param>, value: Param) -> Result<usize, Failure> {
    if params.len() >= MAX_PARAMETERS {
        return Err(Failure::Resource);
    }
    params.push(value);
    Ok(params.len())
}

fn normalize_path(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("${")
        .and_then(|value| value.strip_suffix('}'))
        .unwrap_or(trimmed)
        .trim()
        .to_owned()
}

fn having_operand(
    value: &Value,
    measure_names: &[String],
    measure_exprs: &[String],
    params: &mut Vec<Param>,
) -> Result<String, Failure> {
    if let Some(raw) = value.get("path").and_then(Value::as_str) {
        let name = normalize_path(raw);
        if name == "count" {
            return Ok("COUNT(*)::float8".into());
        }
        let index = measure_names
            .iter()
            .position(|measure| measure == &name)
            .ok_or_else(invalid_plan)?;
        return measure_exprs.get(index).cloned().ok_or_else(invalid_plan);
    }
    let number = value
        .get("literal")
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .ok_or_else(invalid_plan)?;
    let index = add_param(params, Param::Double(number))?;
    Ok(format!("${index}::float8"))
}

fn compile_having(
    node: &Value,
    measure_names: &[String],
    measure_exprs: &[String],
    params: &mut Vec<Param>,
) -> Result<String, Failure> {
    let op = node
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(invalid_plan)?;
    match op {
        "and" | "or" => {
            let args = node
                .get("args")
                .and_then(Value::as_array)
                .ok_or_else(invalid_plan)?;
            let mut compiled = Vec::with_capacity(args.len());
            for arg in args {
                compiled.push(compile_having(arg, measure_names, measure_exprs, params)?);
            }
            Ok(format!(
                "({})",
                compiled.join(if op == "and" { " AND " } else { " OR " })
            ))
        }
        "not" => Ok(format!(
            "NOT ({})",
            compile_having(
                node.get("arg").ok_or_else(invalid_plan)?,
                measure_names,
                measure_exprs,
                params
            )?
        )),
        "in" | "notIn" => {
            let lhs = having_operand(
                node.get("value").ok_or_else(invalid_plan)?,
                measure_names,
                measure_exprs,
                params,
            )?;
            let values = node
                .get("set")
                .and_then(Value::as_array)
                .ok_or_else(invalid_plan)?;
            let mut placeholders = Vec::with_capacity(values.len());
            for item in values {
                let number = item
                    .get("literal")
                    .and_then(Value::as_f64)
                    .filter(|number| number.is_finite())
                    .ok_or_else(invalid_plan)?;
                let index = add_param(params, Param::Double(number))?;
                placeholders.push(format!("${index}::float8"));
            }
            Ok(format!(
                "({lhs} {} ({}))",
                if op == "in" { "IN" } else { "NOT IN" },
                placeholders.join(",")
            ))
        }
        _ => {
            let operator = match op {
                "eq" => "=",
                "ne" => "<>",
                "lt" => "<",
                "lte" => "<=",
                "gt" => ">",
                "gte" => ">=",
                _ => return Err(invalid_plan()),
            };
            let lhs = having_operand(
                node.get("left").ok_or_else(invalid_plan)?,
                measure_names,
                measure_exprs,
                params,
            )?;
            let rhs = having_operand(
                node.get("right").ok_or_else(invalid_plan)?,
                measure_names,
                measure_exprs,
                params,
            )?;
            Ok(format!("({lhs} {operator} {rhs})"))
        }
    }
}

fn measure_expression(name: &str, index: usize) -> Result<String, Failure> {
    let expression = match name {
        "count" => "COUNT(*)::float8".to_owned(),
        "errorCount" => "COUNT(*) FILTER (WHERE f.\"error\" IS NOT NULL)::float8".into(),
        "errorRate" => "(COUNT(*) FILTER (WHERE f.\"error\" IS NOT NULL))::float8 / NULLIF(COUNT(*), 0)".into(),
        "duration.avg" => "AVG(f.\"durationMs\")".into(),
        "duration.min" => "MIN(f.\"durationMs\")".into(),
        "duration.max" => "MAX(f.\"durationMs\")".into(),
        "duration.p50" => "percentile_cont(0.5) WITHIN GROUP (ORDER BY f.\"durationMs\")".into(),
        "duration.p90" => "percentile_cont(0.9) WITHIN GROUP (ORDER BY f.\"durationMs\")".into(),
        "duration.p95" => "percentile_cont(0.95) WITHIN GROUP (ORDER BY f.\"durationMs\")".into(),
        "duration.p99" => "percentile_cont(0.99) WITHIN GROUP (ORDER BY f.\"durationMs\")".into(),
        "timeToFirstToken.avg" => "AVG(f.\"timeToFirstTokenMs\")".into(),
        "timeToFirstToken.min" => "MIN(f.\"timeToFirstTokenMs\")".into(),
        "timeToFirstToken.max" => "MAX(f.\"timeToFirstTokenMs\")".into(),
        "timeToFirstToken.count" => "COUNT(f.\"timeToFirstTokenMs\")::float8".into(),
        "timeToFirstToken.p50" => "percentile_cont(0.5) WITHIN GROUP (ORDER BY f.\"timeToFirstTokenMs\")".into(),
        "timeToFirstToken.p90" => "percentile_cont(0.9) WITHIN GROUP (ORDER BY f.\"timeToFirstTokenMs\")".into(),
        "timeToFirstToken.p95" => "percentile_cont(0.95) WITHIN GROUP (ORDER BY f.\"timeToFirstTokenMs\")".into(),
        "timeToFirstToken.p99" => "percentile_cont(0.99) WITHIN GROUP (ORDER BY f.\"timeToFirstTokenMs\")".into(),
        "timeToFirstChunk.avg" => "AVG(f.\"timeToFirstChunkMs\")".into(),
        "timeToFirstChunk.min" => "MIN(f.\"timeToFirstChunkMs\")".into(),
        "timeToFirstChunk.max" => "MAX(f.\"timeToFirstChunkMs\")".into(),
        "timeToFirstChunk.count" => "COUNT(f.\"timeToFirstChunkMs\")::float8".into(),
        "timeToFirstChunk.p50" => "percentile_cont(0.5) WITHIN GROUP (ORDER BY f.\"timeToFirstChunkMs\")".into(),
        "timeToFirstChunk.p90" => "percentile_cont(0.9) WITHIN GROUP (ORDER BY f.\"timeToFirstChunkMs\")".into(),
        "timeToFirstChunk.p95" => "percentile_cont(0.95) WITHIN GROUP (ORDER BY f.\"timeToFirstChunkMs\")".into(),
        "timeToFirstChunk.p99" => "percentile_cont(0.99) WITHIN GROUP (ORDER BY f.\"timeToFirstChunkMs\")".into(),
        "tokens.input.sum" => "SUM(f.tokens_input) FILTER (WHERE f.usage_bearing)".into(),
        "tokens.input.avg" => "AVG(f.tokens_input) FILTER (WHERE f.usage_bearing)".into(),
        "tokens.output.sum" => "SUM(f.tokens_output) FILTER (WHERE f.usage_bearing)".into(),
        "tokens.output.avg" => "AVG(f.tokens_output) FILTER (WHERE f.usage_bearing)".into(),
        "tokens.total.sum" => "SUM(f.tokens_input + f.tokens_output) FILTER (WHERE f.usage_bearing)".into(),
        "tokens.total.avg" => "AVG(f.tokens_input + f.tokens_output) FILTER (WHERE f.usage_bearing)".into(),
        "tokens.reasoning.sum" => "SUM(f.tokens_reasoning) FILTER (WHERE f.usage_bearing)".into(),
        "tokens.reasoning.avg" => "AVG(f.tokens_reasoning) FILTER (WHERE f.usage_bearing)".into(),
        "tokens.cached.sum" => "SUM(f.tokens_cached) FILTER (WHERE f.usage_bearing)".into(),
        "tokens.cached.avg" => "AVG(f.tokens_cached) FILTER (WHERE f.usage_bearing)".into(),
        "cost.sum" => "CASE WHEN MIN(f.unit_min COLLATE \"C\") IS DISTINCT FROM MAX(f.unit_max COLLATE \"C\") THEN NULL ELSE SUM(f.span_cost) FILTER (WHERE f.has_priced_cost) END".into(),
        "cost.avg" => "CASE WHEN MIN(f.unit_min COLLATE \"C\") IS DISTINCT FROM MAX(f.unit_max COLLATE \"C\") THEN NULL ELSE AVG(f.span_cost) FILTER (WHERE f.has_priced_cost) END".into(),
        _ if name.starts_with("countDistinct.") => format!("COUNT(DISTINCT f.cd{index})::float8"),
        _ => return Err(invalid_plan()),
    };
    Ok(expression)
}

fn cost_needed(plan: &Plan) -> bool {
    plan.measures
        .iter()
        .any(|measure| measure.starts_with("cost."))
}

fn usage_needed(plan: &Plan) -> bool {
    plan.measures
        .iter()
        .any(|measure| measure.starts_with("tokens.") || measure.starts_with("cost."))
}

fn span_column(name: &str) -> Option<&'static str> {
    Some(match name {
        "name" => "name",
        "spanType" => "spanType",
        "entityType" => "entityType",
        "entityId" => "entityId",
        "entityName" => "entityName",
        "parentEntityType" => "parentEntityType",
        "parentEntityName" => "parentEntityName",
        "rootEntityType" => "rootEntityType",
        "rootEntityName" => "rootEntityName",
        "environment" => "environment",
        "outcome" => "outcome",
        "stopReason" => "stopReason",
        "serviceName" => "serviceName",
        "threadId" => "threadId",
        "resourceId" => "resourceId",
        "userId" => "userId",
        "sessionId" => "sessionId",
        "organizationId" => "organizationId",
        "experimentId" => "experimentId",
        "model" => "model",
        "provider" => "provider",
        "traceId" => "traceId",
        _ => return None,
    })
}

fn dimension_expression(name: &str, alias: &str) -> Result<String, Failure> {
    Ok(match name {
        "status" => {
            format!("CASE WHEN {alias}.\"error\" IS NOT NULL THEN 'error' ELSE 'success' END")
        }
        "executionSource" => format!("{alias}.\"executionSource\""),
        column => format!(
            "{alias}.\"{}\"",
            span_column(column).ok_or_else(invalid_plan)?
        ),
    })
}

pub(super) fn build(
    plan: &Plan,
    scope: &super::super::observability_scope::ObservabilityScope,
) -> Result<(String, Vec<Param>), Failure> {
    if plan.measures.len() > MAX_MEASURES {
        return Err(Failure::Resource);
    }
    let mut params = vec![
        Param::Text(plan.from.to_rfc3339()),
        Param::Text(plan.to.to_rfc3339()),
    ];
    let mut projected = Vec::with_capacity(plan.dimension_names.len() + plan.measures.len());
    for (index, name) in plan.dimension_names.iter().enumerate() {
        projected.push(format!(
            "({}) COLLATE \"C\" AS d{index}",
            dimension_expression(name, "n")?
        ));
    }
    for (index, measure) in plan.measures.iter().enumerate() {
        if let Some(path) = measure.strip_prefix("countDistinct.") {
            let expression = if path == "traceId" {
                "n.\"traceId\"".to_owned()
            } else {
                dimension_expression(path, "n")?
            };
            projected.push(format!("({expression}) COLLATE \"C\" AS cd{index}"));
        }
    }
    let derived = r#"(EXTRACT(EPOCH FROM (s."endedAt" - s."startedAt")) * 1000)::float8 AS "durationMs",
        CASE WHEN s."error" IS NOT NULL THEN 'error' ELSE 'success' END AS "status""#;
    let extras = if projected.is_empty() {
        String::new()
    } else {
        format!(",{}", projected.join(","))
    };
    let span_scope = scope.span_predicate("s.");
    let mut sql = format!(
        r#"WITH normalized AS MATERIALIZED (
        SELECT s."traceId",s."spanId",s."parentSpanId",s.name,s."spanType",s."entityType",s."entityId",s."entityVersionId",
            s."entityName",s."parentEntityType",s."parentEntityId",s."parentEntityVersionId",s."parentEntityName",
            s."rootEntityType",s."rootEntityId",s."rootEntityVersionId",s."rootEntityName",s."runId",s."requestId",
            s.environment,s.outcome,s."stopReason",s."serviceName",s."threadId",s."resourceId",s."userId",
            s."sessionId",s."organizationId",s."experimentId",s.model,s.provider,s."source" AS "executionSource",
            s."inputPreview",s."outputPreview",s."errorPreview",
            s."timeToFirstTokenMs",s."timeToFirstChunkMs",s.error,s."startedAt" AT TIME ZONE 'UTC' AS "startedAt",
            s."endedAt" AT TIME ZONE 'UTC' AS "endedAt",{derived}
        FROM public.scarlett_ai_spans s
        WHERE {span_scope}
          AND s."endedAt" IS NOT NULL AND s."endedAt">=($1::timestamptz AT TIME ZONE 'UTC')
          AND s."startedAt">=($1::timestamptz AT TIME ZONE 'UTC')
          AND s."startedAt"<($2::timestamptz AT TIME ZONE 'UTC')
    ), selected AS MATERIALIZED (
        SELECT n.*{extras} FROM normalized n WHERE TRUE"#
    );
    if let Some(tree) = &plan.where_tree {
        let mut next_parameter = params.len();
        let predicate = compile_predicate(tree, "n", &mut params, &mut next_parameter, scope);
        write!(sql, " AND ({predicate})").map_err(|error| Failure::Other(error.to_string()))?;
    }
    if usage_needed(plan) {
        super::usage::append(&mut sql, scope);
    } else {
        sql.push_str("), facts AS MATERIALIZED (SELECT n.* FROM selected n)");
    }
    let dimensions = (0..plan.dimension_names.len())
        .map(|index| format!("d{index}"))
        .collect::<Vec<_>>();
    let dimensions_joined = dimensions.join(",");
    let dimension_prefix = if dimensions.is_empty() {
        String::new()
    } else {
        format!("{dimensions_joined},")
    };
    let group_by = if dimensions.is_empty() {
        "()"
    } else {
        &dimensions_joined
    };
    let measure_exprs = plan
        .measures
        .iter()
        .enumerate()
        .map(|(index, name)| measure_expression(name, index))
        .collect::<Result<Vec<_>, _>>()?;
    let measures_select = measure_exprs
        .iter()
        .enumerate()
        .map(|(index, expression)| format!("{expression} AS m{index}"))
        .collect::<Vec<_>>()
        .join(",");
    let cost = cost_needed(plan);
    let cost_select = if cost {
        ", CASE WHEN COUNT(*) FILTER (WHERE f.usage_bearing)=0 THEN NULL ELSE (COUNT(*) FILTER (WHERE f.covered))::float8 / COUNT(*) FILTER (WHERE f.usage_bearing) END AS cost_coverage, CASE WHEN MIN(f.unit_min COLLATE \"C\") IS DISTINCT FROM MAX(f.unit_max COLLATE \"C\") THEN 'mixed' ELSE MIN(f.unit_min COLLATE \"C\") END AS cost_unit"
    } else {
        ""
    };
    let order = if plan.order_field == "count" {
        "group_count".to_owned()
    } else if let Some(index) = plan
        .measures
        .iter()
        .position(|name| name == &plan.order_field)
    {
        format!("m{index}")
    } else {
        format!(
            "d{}",
            plan.dimension_names
                .iter()
                .position(|name| name == &plan.order_field)
                .ok_or_else(invalid_plan)?
        )
    };
    let direction = if plan.order_desc { "DESC" } else { "ASC" };
    let mut order_sql = format!("{order} {direction} NULLS LAST");
    for dimension in &dimensions {
        write!(order_sql, ",{dimension} ASC NULLS LAST")
            .map_err(|error| Failure::Other(error.to_string()))?;
    }
    if plan
        .having
        .as_ref()
        .is_some_and(|tree| super::validate::check_complexity(tree, "having").is_some())
    {
        return Err(Failure::Resource);
    }
    let having_sql = match &plan.having {
        Some(tree) => format!(
            " AND ({})",
            compile_having(tree, &plan.measures, &measure_exprs, &mut params)?
        ),
        None => String::new(),
    };
    let limit_index = add_param(&mut params, Param::Double(plan.limit as f64))?;
    write!(sql, ", groups AS (SELECT {dimension_prefix}{measures_select},COUNT(*)::float8 AS group_count{cost_select} FROM facts f GROUP BY {group_by} HAVING COUNT(*)>0{having_sql} ORDER BY {order_sql} LIMIT (${limit_index}::bigint+1)), ranked AS (SELECT *,ROW_NUMBER() OVER (ORDER BY {order_sql}) AS rnk FROM groups)")
        .map_err(|error| Failure::Other(error.to_string()))?;
    if let Some(seconds) = plan.interval_seconds {
        let interval_index = add_param(&mut params, Param::Double(seconds as f64))?;
        let bucket = format!(
            "(floor(EXTRACT(EPOCH FROM (f.\"startedAt\" AT TIME ZONE 'UTC'))/${interval_index}::float8)*${interval_index}::float8)::bigint"
        );
        let join = dimensions
            .iter()
            .map(|dimension| format!(" AND f.{dimension} IS NOT DISTINCT FROM g.{dimension}"))
            .collect::<String>();
        let bucket_dimension_select = dimensions
            .iter()
            .map(|dimension| format!("g.{dimension}"))
            .collect::<Vec<_>>()
            .join(",");
        let bucket_dimension_select = if bucket_dimension_select.is_empty() {
            String::new()
        } else {
            format!("{bucket_dimension_select},")
        };
        let group_dims = dimensions
            .iter()
            .map(|dimension| format!(",g.{dimension}"))
            .collect::<String>();
        write!(sql, ", output AS (SELECT g.rnk,{bucket_dimension_select}{bucket} AS bucket,{measures_select}{cost_select} FROM ranked g JOIN facts f ON g.rnk<=${limit_index}::bigint{join} GROUP BY g.rnk,bucket{group_dims})")
            .map_err(|error| Failure::Other(error.to_string()))?;
    } else {
        let cost_output = if cost { ",cost_coverage,cost_unit" } else { "" };
        write!(sql, ", output AS (SELECT rnk,{dimension_prefix}{}{cost_output} FROM ranked WHERE rnk<=${limit_index}::bigint)",
            plan.measures.iter().enumerate().map(|(index, _)| format!("m{index}")).collect::<Vec<_>>().join(","))
            .map_err(|error| Failure::Other(error.to_string()))?;
    }
    let bytes = dimensions
        .iter()
        .map(|dimension| format!("COALESCE(octet_length(o.{dimension})::bigint,0)"))
        .chain(cost.then_some("COALESCE(octet_length(o.cost_unit)::bigint,0)".to_owned()))
        .collect::<Vec<_>>()
        .join("+");
    let bytes = if bytes.is_empty() { "0" } else { &bytes };
    write!(sql, ", meta AS (SELECT COALESCE(SUM({bytes}),0)>{BYTE_CAP} AS overflow,EXISTS(SELECT 1 FROM ranked WHERE rnk>${limit_index}::bigint) AS truncated FROM output o) SELECT meta.overflow,meta.truncated,o.rnk")
        .map_err(|error| Failure::Other(error.to_string()))?;
    if plan.interval_seconds.is_some() {
        sql.push_str(",o.bucket");
    }
    for index in 0..dimensions.len() {
        write!(sql, ",o.d{index}").map_err(|error| Failure::Other(error.to_string()))?;
    }
    for index in 0..plan.measures.len() {
        write!(sql, ",o.m{index}").map_err(|error| Failure::Other(error.to_string()))?;
    }
    if cost {
        sql.push_str(",o.cost_coverage,o.cost_unit");
    }
    sql.push_str(" FROM meta LEFT JOIN output o ON NOT meta.overflow ORDER BY o.rnk");
    if plan.interval_seconds.is_some() {
        sql.push_str(",o.bucket");
    }
    if params.len() > MAX_PARAMETERS || sql.len() > MAX_STATEMENT_BYTES {
        return Err(Failure::Resource);
    }
    Ok((sql, params))
}

pub(super) async fn execute(
    connection: &mut sqlx::PgConnection,
    plan: &Plan,
    scope: &super::super::observability_scope::ObservabilityScope,
) -> Result<Value, Failure> {
    let (sql, params) = build(plan, scope)?;
    let mut query = sqlx::query(&sql);
    for param in params {
        query = match param {
            Param::Text(value) => query.bind(value),
            Param::Double(value) => query.bind(value),
        };
    }
    use futures_util::TryStreamExt as _;
    use sqlx::Row as _;
    let mut rows = query.fetch(connection);
    let mut output = Vec::new();
    let mut output_bytes = 0usize;
    let mut truncated = false;
    while let Some(row) = rows.try_next().await? {
        if row.try_get::<bool, _>("overflow")? {
            return Err(Failure::Resource);
        }
        truncated = row.try_get("truncated")?;
        if row.try_get::<Option<i64>, _>("rnk")?.is_none() {
            continue;
        }
        let mut dimensions = serde_json::Map::new();
        for (index, name) in plan.dimension_names.iter().enumerate() {
            let value: Option<String> = row.try_get(format!("d{index}").as_str())?;
            dimensions.insert(
                name.clone(),
                value.map(Value::String).unwrap_or(Value::Null),
            );
        }
        let mut measures = serde_json::Map::new();
        for (index, name) in plan.measures.iter().enumerate() {
            let value: Option<f64> = row.try_get(format!("m{index}").as_str())?;
            let number = match value {
                Some(n) if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 => {
                    json!(n as i64)
                }
                Some(n) => json!(n),
                None => Value::Null,
            };
            measures.insert(name.clone(), number);
        }
        let mut item = serde_json::Map::new();
        if !dimensions.is_empty() {
            item.insert("dimensions".into(), Value::Object(dimensions));
        }
        if plan.interval_seconds.is_some() {
            let seconds: Option<i64> = row.try_get("bucket")?;
            let timestamp = seconds
                .and_then(|value| chrono::DateTime::from_timestamp(value, 0))
                .ok_or_else(invalid_plan)?;
            item.insert(
                "bucket".into(),
                Value::String(timestamp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
            );
        }
        item.insert("measures".into(), Value::Object(measures));
        if cost_needed(plan) {
            let coverage: Option<f64> = row.try_get("cost_coverage")?;
            let unit: Option<String> = row.try_get("cost_unit")?;
            item.insert("cost".into(), json!({"coverage":coverage,"unit":unit}));
        }
        let row_value = Value::Object(item);
        let encoded =
            serde_json::to_vec(&row_value).map_err(|error| Failure::Other(error.to_string()))?;
        output_bytes = output_bytes
            .checked_add(encoded.len())
            .ok_or(Failure::Resource)?;
        if output_bytes > BYTE_CAP {
            return Err(Failure::Resource);
        }
        output.push(row_value);
    }
    Ok(json!({"rows":output,"truncated":truncated}))
}
