use super::super::observability_scope::ObservabilityScope;
use super::super::observability_traces::completed_current_roots_where;
use super::predicate::{compile_where, metadata_string_sql};
use super::validate::{
    Dim, DistinctTarget, DurationStat, Measure, Order, Plan, TokenKind, TokenStat, UsageStat,
    normalize_measure_reference,
};
use chrono::{DateTime, SecondsFormat};
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use sqlx::Row;
use std::fmt::Write as _;

pub(super) const BYTE_CAP: usize = 8 * 1024 * 1024;
const MAX_MEASURES: usize = 128;
const MAX_PARAMETERS: usize = 12_000;
const MAX_STATEMENT_BYTES: usize = 1024 * 1024;
const INPUT_METRIC: &str = "scarlett_model_total_input_tokens";
const OUTPUT_METRIC: &str = "scarlett_model_total_output_tokens";
const REASONING_METRIC: &str = "scarlett_model_output_reasoning_tokens";
const CACHED_METRIC: &str = "scarlett_model_input_cache_read_tokens";
const MIXED_UNITS: &str = "MIN(f.unit_min COLLATE \"C\") <> MAX(f.unit_max COLLATE \"C\")";
const COST_COVERAGE: &str = "(COUNT(*) FILTER (WHERE f.covered))::float8 / NULLIF(COUNT(*) FILTER (WHERE f.usage_bearing), 0) AS cost_coverage";
const COST_COLUMNS: [&str; 2] = ["cost_coverage", "cost_unit"];

#[derive(Debug)]
pub(super) enum DbFailure {
    Resource,
    Timeout,
    Other(String),
}

impl From<sqlx::Error> for DbFailure {
    fn from(error: sqlx::Error) -> Self {
        if let Some(db) = error.as_database_error() {
            match db.code().as_deref() {
                Some("53200" | "53400") => return Self::Resource,
                Some("57014") if db.message().contains("statement timeout") => {
                    return Self::Timeout;
                }
                _ => {}
            }
        }
        Self::Other(error.to_string())
    }
}

pub(super) fn resource_payload() -> Value {
    json!({"code":"TRACE_QUERY_RESOURCE_LIMIT","message":"The query exceeded its resource limit"})
}

pub(super) fn timeout_payload() -> Value {
    json!({"code":"TRACE_QUERY_EXECUTION_TIMEOUT","message":"The query exceeded its execution timeout"})
}

fn invalid_plan() -> DbFailure {
    DbFailure::Other("Invalid compiled trace aggregate plan".into())
}

fn parameter(binds: &mut Vec<Value>, value: Value) -> usize {
    binds.push(value);
    binds.len()
}

fn dim_expr(dim: &Dim, binds: &mut Vec<Value>) -> String {
    let expr = match dim {
        Dim::Column(col) => format!("c.\"{col}\""),
        Dim::Status => "CASE WHEN c.\"error\" IS NOT NULL THEN 'error' ELSE 'success' END".into(),
        Dim::ExecutionSource => "c.\"source\"".into(),
        Dim::Metadata(key) => metadata_string_sql(parameter(binds, json!(key))),
    };
    format!("({expr}) COLLATE \"C\"")
}

fn measure_expr(measure: &Measure, index: usize) -> String {
    match measure {
        Measure::Count => "COUNT(*)::float8".into(),
        Measure::ErrorCount => "(COUNT(*) FILTER (WHERE f.is_error))::float8".into(),
        Measure::ErrorRate => "(COUNT(*) FILTER (WHERE f.is_error))::float8 / COUNT(*)".into(),
        Measure::Duration(stat) => {
            let col = "f.duration_ms";
            match stat {
                DurationStat::Avg => format!("AVG({col})"),
                DurationStat::Min => format!("MIN({col})"),
                DurationStat::Max => format!("MAX({col})"),
                DurationStat::P50 => percentile(col, 0.5),
                DurationStat::P90 => percentile(col, 0.9),
                DurationStat::P95 => percentile(col, 0.95),
                DurationStat::P99 => percentile(col, 0.99),
            }
        }
        Measure::Token(stat) => timing("f.ttf_token", *stat),
        Measure::Chunk(stat) => timing("f.ttf_chunk", *stat),
        Measure::CountDistinct(DistinctTarget::Dim(dim)) => {
            format!("COUNT(DISTINCT f.d{dim})::float8")
        }
        Measure::CountDistinct(_) => format!("COUNT(DISTINCT f.cd{index})::float8"),
        Measure::Tokens(kind, stat) => {
            let value = match kind {
                TokenKind::Input => "f.tokens_input",
                TokenKind::Output => "f.tokens_output",
                TokenKind::Total => "f.tokens_input + f.tokens_output",
                TokenKind::Reasoning => "f.tokens_reasoning",
                TokenKind::Cached => "f.tokens_cached",
            };
            format!("{}({value})", usage_aggregation(*stat))
        }
        Measure::Cost(stat) => format!(
            "CASE WHEN {MIXED_UNITS} THEN NULL ELSE {}(f.trace_cost) END",
            usage_aggregation(*stat)
        ),
    }
}

fn usage_aggregation(stat: UsageStat) -> &'static str {
    match stat {
        UsageStat::Sum => "SUM",
        UsageStat::Avg => "AVG",
    }
}

fn usage_facts(sql: &mut String, reduce_prices: bool, scope: &ObservabilityScope) {
    usage_samples(sql, scope);
    let source = if reduce_prices {
        priced_samples(sql);
        "priced_samples"
    } else {
        "usage_samples"
    };
    let _ = write!(
        sql,
        r#",
        usage AS (SELECT trace_id,
            COALESCE(SUM(sample) FILTER (WHERE name = '{INPUT_METRIC}'), 0) AS tokens_input,
            COALESCE(SUM(sample) FILTER (WHERE name = '{OUTPUT_METRIC}'), 0) AS tokens_output,
            COALESCE(SUM(sample) FILTER (WHERE name = '{REASONING_METRIC}'), 0) AS tokens_reasoning,
            COALESCE(SUM(sample) FILTER (WHERE name = '{CACHED_METRIC}'), 0) AS tokens_cached"#
    );
    if reduce_prices {
        sql.push_str(
            r#",
            SUM(amount) FILTER (WHERE priced) AS trace_cost,
            BOOL_OR(priced) AND NOT BOOL_OR(failed) AS covered,
            MIN(unit COLLATE "C") FILTER (WHERE priced) AS unit_min,
            MAX(unit COLLATE "C") FILTER (WHERE priced) AS unit_max"#,
        );
    }
    let _ = write!(
        sql,
        r#"
            FROM (SELECT *, CASE WHEN jsonb_typeof(payload->'value') = 'number'
                                THEN (payload->>'value')::float8 END AS sample FROM {source}) samples
            GROUP BY trace_id),
        facts AS (SELECT c.*, u.tokens_input, u.tokens_output, u.tokens_reasoning, u.tokens_cached"#
    );
    if reduce_prices {
        sql.push_str(", u.trace_id IS NOT NULL AS usage_bearing, u.covered, u.trace_cost, u.unit_min, u.unit_max");
    }
    sql.push_str(" FROM candidates c LEFT JOIN usage u USING (trace_id)");
}

fn usage_samples(sql: &mut String, scope: &ObservabilityScope) {
    let event_scope = scope.event_predicate("m.");
    let _ = write!(
        sql,
        r#"),
        usage_samples AS (
            SELECT DISTINCT ON ((m.payload->>'metricId') COLLATE "C")
                m.payload->>'traceId' AS trace_id, m.payload->>'name' AS name, m.payload
            FROM public.scarlett_observability_events m
            WHERE m.kind = 'metric' AND m.timestamp >= $1::timestamptz
              AND {event_scope}
              AND jsonb_typeof(m.payload->'traceId') = 'string'
              AND jsonb_typeof(m.payload->'metricId') = 'string'
              AND jsonb_typeof(m.payload->'value') = 'number'
              AND m.payload->>'name' IN ('{INPUT_METRIC}', '{OUTPUT_METRIC}', '{REASONING_METRIC}', '{CACHED_METRIC}')
              AND m.payload->>'traceId' IN (SELECT trace_id FROM candidates)
            ORDER BY (m.payload->>'metricId') COLLATE "C", m.timestamp, m.id COLLATE "C"
        )"#
    );
}

fn priced_samples(sql: &mut String) {
    let _ = write!(
        sql,
        r#",
        price_fields AS (
            SELECT *, name IN ('{INPUT_METRIC}', '{OUTPUT_METRIC}') AS total,
                CASE WHEN name IN ('{INPUT_METRIC}', '{OUTPUT_METRIC}')
                       AND jsonb_typeof(payload->'estimatedCost') = 'number'
                     THEN (payload->>'estimatedCost')::float8 END AS amount,
                CASE WHEN jsonb_typeof(payload->'costUnit') = 'string'
                     THEN payload->>'costUnit' END AS unit,
                COALESCE(jsonb_typeof(payload->'costMetadata'->'error'), 'null') <> 'null' AS has_error,
                COALESCE(payload->'costMetadata'->'error' = '"partial_cost"'::jsonb, false) AS partial_cost
            FROM usage_samples
        ),
        priced_samples AS (
            SELECT *,
                total AND amount IS NOT NULL AND unit IS NOT NULL AND (NOT has_error OR partial_cost) AS priced,
                total AND (has_error OR (amount IS NOT NULL AND unit IS NULL)) AS failed
            FROM price_fields
        )"#
    );
}

fn timing(col: &str, stat: TokenStat) -> String {
    match stat {
        TokenStat::Avg => format!("AVG({col})"),
        TokenStat::Min => format!("MIN({col})"),
        TokenStat::Max => format!("MAX({col})"),
        TokenStat::Count => format!("COUNT({col})::float8"),
        TokenStat::P50 => percentile(col, 0.5),
        TokenStat::P90 => percentile(col, 0.9),
        TokenStat::P95 => percentile(col, 0.95),
        TokenStat::P99 => percentile(col, 0.99),
    }
}

fn percentile(col: &str, q: f64) -> String {
    format!("percentile_cont({q}) WITHIN GROUP (ORDER BY {col})")
}

fn having_operand<'a>(
    value: &Value,
    measures: &'a [String],
    names: &[String],
    binds: &mut Vec<Value>,
) -> Option<std::borrow::Cow<'a, str>> {
    if let Some(path) = value.get("path").and_then(Value::as_str) {
        let path = normalize_measure_reference(path);
        if path == "count" {
            return Some("COUNT(*)::float8".into());
        }
        let index = names.iter().position(|name| *name == path)?;
        Some(measures.get(index)?.as_str().into())
    } else {
        let number = value.get("literal")?.as_f64()?;
        let index = parameter(binds, json!(number));
        Some(format!("${index}::float8").into())
    }
}

fn having(
    tree: &Value,
    measures: &[String],
    names: &[String],
    binds: &mut Vec<Value>,
) -> Option<String> {
    let op = tree.get("op")?.as_str()?;
    match op {
        "and" | "or" => {
            let parts = tree
                .get("args")?
                .as_array()?
                .iter()
                .map(|arg| having(arg, measures, names, binds))
                .collect::<Option<Vec<_>>>()?;
            let join = if op == "and" { " AND " } else { " OR " };
            Some(format!("({})", parts.join(join)))
        }
        "not" => Some(format!(
            "NOT ({})",
            having(tree.get("arg")?, measures, names, binds)?
        )),
        "in" | "notIn" => {
            let operand = having_operand(tree.get("value")?, measures, names, binds)?;
            let set = tree
                .get("set")?
                .as_array()?
                .iter()
                .map(|value| {
                    value
                        .as_f64()
                        .map(|number| format!("${}::float8", parameter(binds, json!(number))))
                })
                .collect::<Option<Vec<_>>>()?;
            let op = if op == "in" { "IN" } else { "NOT IN" };
            Some(format!("({operand} {op} ({}))", set.join(", ")))
        }
        _ => {
            let op = match op {
                "eq" => "=",
                "ne" => "<>",
                "lt" => "<",
                "lte" => "<=",
                "gt" => ">",
                "gte" => ">=",
                _ => return None,
            };
            let left = having_operand(tree.get("left")?, measures, names, binds)?;
            let right = having_operand(tree.get("right")?, measures, names, binds)?;
            Some(format!("({left} {op} {right})"))
        }
    }
}

fn instant(millis: i64) -> Result<Value, DbFailure> {
    Ok(json!(
        DateTime::from_timestamp_millis(millis)
            .ok_or_else(invalid_plan)?
            .to_rfc3339_opts(SecondsFormat::Millis, true)
    ))
}

fn build(plan: &Plan, scope: &ObservabilityScope) -> Result<(String, Vec<Value>), DbFailure> {
    if plan.measures.len() > MAX_MEASURES {
        return Err(DbFailure::Resource);
    }
    let cost = plan.has_cost();
    let usage = cost
        || plan
            .measures
            .iter()
            .any(|m| matches!(m, Measure::Tokens(..)));
    let mut binds = vec![instant(plan.from_ms)?, instant(plan.to_ms)?];
    let mut facts = Vec::new();
    if usage {
        facts.push("c.\"traceId\" AS trace_id".into());
    }
    let mut dims = Vec::with_capacity(plan.dims.len());
    for (index, dim) in plan.dims.iter().enumerate() {
        let alias = format!("d{index}");
        facts.push(format!("{} AS {alias}", dim_expr(dim, &mut binds)));
        dims.push(alias);
    }
    let mut duration = false;
    let mut error = false;
    let mut token = false;
    let mut chunk = false;
    for (i, measure) in plan.measures.iter().enumerate() {
        match measure {
            Measure::Duration(_) => duration = true,
            Measure::ErrorCount | Measure::ErrorRate => error = true,
            Measure::Token(_) => token = true,
            Measure::Chunk(_) => chunk = true,
            Measure::CountDistinct(DistinctTarget::TraceId) => {
                facts.push(format!("c.\"traceId\" COLLATE \"C\" AS cd{i}"));
            }
            Measure::CountDistinct(DistinctTarget::Field(dim)) => {
                facts.push(format!("{} AS cd{i}", dim_expr(dim, &mut binds)));
            }
            _ => {}
        }
    }
    if duration {
        facts.push(
            "(EXTRACT(EPOCH FROM (c.\"endedAt\" - c.\"startedAt\")) * 1000)::float8 AS duration_ms"
                .into(),
        );
    }
    if error {
        facts.push("c.\"error\" IS NOT NULL AS is_error".into());
    }
    if token {
        facts.push("c.\"timeToFirstTokenMs\" AS ttf_token".into());
    }
    if chunk {
        facts.push("c.\"timeToFirstChunkMs\" AS ttf_chunk".into());
    }
    if let Some(width) = plan.width_s {
        let width = parameter(&mut binds, json!(width));
        facts.push(format!("(floor(EXTRACT(EPOCH FROM c.\"startedAt\" AT TIME ZONE 'UTC') / ${width}::bigint) * ${width}::bigint)::bigint AS bucket"));
    }
    if facts.is_empty() {
        facts.push("1 AS root".into());
    }
    let population = if usage { "candidates" } else { "facts" };
    let roots = completed_current_roots_where(scope);
    let mut sql = format!(
        "WITH {population} AS (SELECT {} FROM public.scarlett_ai_spans c WHERE {roots}",
        facts.join(", ")
    );
    if let Some(tree) = &plan.where_tree {
        let where_sql = compile_where(tree, &mut binds, scope).ok_or_else(invalid_plan)?;
        let _ = write!(sql, " AND ({where_sql})");
    }
    if usage {
        usage_facts(&mut sql, cost || plan.width_s.is_some(), scope);
    }
    let measures: Vec<_> = plan
        .measures
        .iter()
        .enumerate()
        .map(|(i, m)| measure_expr(m, i))
        .collect();
    let mut measure_columns: Vec<_> = measures
        .iter()
        .enumerate()
        .map(|(i, m)| format!("{m} AS m{i}"))
        .collect();
    let mut output_columns: Vec<_> = (0..plan.measures.len()).map(|i| format!("m{i}")).collect();
    if cost {
        measure_columns.push(COST_COVERAGE.into());
        measure_columns.push(format!(
            "CASE WHEN {MIXED_UNITS} THEN 'mixed' ELSE MIN(f.unit_min COLLATE \"C\") END AS cost_unit"
        ));
        output_columns.extend(COST_COLUMNS.map(str::to_owned));
    }
    let order_col = match plan.order {
        Order::Count => "group_count".into(),
        Order::Dim(i) => format!("d{i}"),
        Order::Measure(i) => format!("m{i}"),
    };
    let direction = if plan.order_desc { "DESC" } else { "ASC" };
    let mut order = format!("{order_col} {direction} NULLS LAST");
    for dim in &dims {
        let _ = write!(order, ", {dim} ASC NULLS LAST");
    }
    let dimensions = dims.join(", ");
    let group_by = if dims.is_empty() { "()" } else { &dimensions };
    let dimension_cols = if dims.is_empty() {
        String::new()
    } else {
        format!("{dimensions}, ")
    };
    let having_sql = match &plan.having {
        Some(tree) => format!(
            " AND ({})",
            having(tree, &measures, &plan.measure_names, &mut binds).ok_or_else(invalid_plan)?
        ),
        None => String::new(),
    };
    let limit = parameter(&mut binds, json!(plan.limit));
    let columns = measure_columns.join(", ");
    let ranking_columns = if !usage || plan.width_s.is_none() {
        format!("{columns}, ")
    } else if let Order::Measure(i) = plan.order {
        let measure = measure_columns.get(i).ok_or_else(invalid_plan)?;
        format!("{measure}, ")
    } else {
        String::new()
    };
    let _ = write!(
        sql,
        "),\ngroups AS (SELECT {dimension_cols}{ranking_columns}COUNT(*)::float8 AS group_count
        FROM facts f GROUP BY {group_by} HAVING COUNT(*) > 0{having_sql}
        ORDER BY {order} LIMIT (${limit}::bigint + 1)),
        ranked AS (SELECT *, ROW_NUMBER() OVER (ORDER BY {order}) AS rnk FROM groups),
        retained AS MATERIALIZED ("
    );
    if plan.width_s.is_some() {
        let mut select = String::new();
        let mut group = String::new();
        let mut join = String::from("true");
        for dim in &dims {
            let _ = write!(select, "f.{dim}, ");
            let _ = write!(group, ", f.{dim}");
            let _ = write!(
                join,
                " AND COALESCE(f.{dim}, '') = COALESCE(g.{dim}, '') AND (f.{dim} IS NULL) = (g.{dim} IS NULL)"
            );
        }
        let _ = write!(
            sql,
            "SELECT g.rnk, f.bucket, {select}{columns}
            FROM ranked g JOIN facts f ON {join} WHERE g.rnk <= ${limit}::bigint
            GROUP BY g.rnk, f.bucket{group}"
        );
    } else {
        let _ = write!(
            sql,
            "SELECT rnk, {dimension_cols}{} FROM ranked WHERE rnk <= ${limit}::bigint",
            output_columns.join(", ")
        );
    }
    let row_bytes = dims
        .iter()
        .map(String::as_str)
        .chain(cost.then_some("cost_unit"))
        .map(|col| format!("COALESCE(octet_length({col})::bigint, 0)"))
        .collect::<Vec<_>>()
        .join(" + ");
    let row_bytes = if row_bytes.is_empty() {
        "0"
    } else {
        &row_bytes
    };
    let _ = write!(
        sql,
        "),\nmeta AS (SELECT COALESCE(SUM({row_bytes}), 0) > {BYTE_CAP} AS overflow,
        EXISTS (SELECT 1 FROM ranked WHERE rnk > ${limit}::bigint) AS truncated FROM retained)
        SELECT meta.overflow, meta.truncated, r.rnk"
    );
    if plan.width_s.is_some() {
        sql.push_str(", r.bucket");
    }
    for column in dims.iter().chain(&output_columns) {
        let _ = write!(sql, ", r.{column}");
    }
    sql.push_str(" FROM meta LEFT JOIN retained r ON NOT meta.overflow ORDER BY r.rnk");
    if plan.width_s.is_some() {
        sql.push_str(", r.bucket");
    }
    if binds.len() > MAX_PARAMETERS || sql.len() > MAX_STATEMENT_BYTES {
        return Err(DbFailure::Resource);
    }
    Ok((sql, binds))
}

pub(super) async fn fetch(
    connection: &mut sqlx::PgConnection,
    plan: &Plan,
    scope: &ObservabilityScope,
) -> Result<Vec<u8>, DbFailure> {
    let (sql, binds) = build(plan, scope)?;
    let mut query = sqlx::query(&sql);
    for value in binds {
        query = match value {
            Value::Number(n) if n.is_f64() => query.bind(n.as_f64()),
            Value::Number(n) => query.bind(n.as_i64()),
            Value::String(s) => query.bind(s),
            Value::Bool(b) => query.bind(b),
            _ => return Err(invalid_plan()),
        };
    }
    let mut rows = query.fetch(connection);
    let mut body = super::wire::Body::new(plan);
    let mut truncated = false;
    while let Some(row) = rows.try_next().await? {
        if row.try_get::<bool, _>("overflow")? {
            return Err(DbFailure::Resource);
        }
        truncated = row.try_get("truncated")?;
        if row.try_get::<Option<i64>, _>("rnk")?.is_some() {
            body.push(&row)?;
        }
    }
    body.finish(truncated)
}
